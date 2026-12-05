use super::{ActiveApplication, ApplicationChoice, ApplicationIcon, decode_icon};
use std::ffi::{CStr, CString, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

type Ref = *mut c_void;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(options: u32, relative_to_window: u32) -> Ref;
    static kCGWindowOwnerPID: Ref;
    static kCGWindowLayer: Ref;
    static kCGWindowOwnerName: Ref;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(array: Ref) -> isize;
    fn CFArrayGetValueAtIndex(array: Ref, index: isize) -> Ref;
    fn CFDictionaryGetValue(dictionary: Ref, key: Ref) -> Ref;
    fn CFNumberGetValue(number: Ref, number_type: isize, value: Ref) -> u8;
    fn CFStringGetCString(string: Ref, buffer: *mut i8, size: isize, encoding: u32) -> u8;
    fn CFStringCreateWithCString(allocator: Ref, string: *const i8, encoding: u32) -> Ref;
    fn CFURLCreateWithFileSystemPath(
        allocator: Ref,
        path: Ref,
        style: isize,
        is_directory: u8,
    ) -> Ref;
    fn CFURLCopyFileSystemPath(url: Ref, style: isize) -> Ref;
    fn CFBundleCreate(allocator: Ref, bundle_url: Ref) -> Ref;
    fn CFBundleGetIdentifier(bundle: Ref) -> Ref;
    fn CFBundleCopyExecutableURL(bundle: Ref) -> Ref;
    fn CFRelease(object: Ref);
}

#[link(name = "objc", kind = "dylib")]
unsafe extern "C" {
    fn objc_getClass(name: *const i8) -> Ref;
    fn sel_registerName(name: *const i8) -> Ref;
    fn objc_msgSend();
}

pub fn current() -> Option<ActiveApplication> {
    let (process_id, owner_name) = window_owner()?;
    unsafe {
        let pool = send(objc_getClass(c"NSAutoreleasePool".as_ptr()), c"alloc");
        let pool = send(pool, c"init");
        let result = {
            let class = objc_getClass(c"NSRunningApplication".as_ptr());
            let application = send_pid(
                class,
                c"runningApplicationWithProcessIdentifier:",
                process_id,
            );
            let name = string(send(application, c"localizedName")).unwrap_or(owner_name);
            let executable_url = send(application, c"executableURL");
            let executable = string(send(executable_url, c"path")).unwrap_or_default();
            let bundle_id = string(send(application, c"bundleIdentifier"));
            Some(ActiveApplication {
                process_id: process_id as u32,
                name,
                executable,
                bundle_id,
            })
        };
        send(pool, c"drain");
        result
    }
}

pub fn discover() -> Vec<ApplicationChoice> {
    let mut paths = Vec::new();
    collect_bundles(Path::new("/Applications"), 1, &mut paths);
    collect_bundles(Path::new("/System/Applications"), 1, &mut paths);
    if let Some(home) = std::env::var_os("HOME") {
        collect_bundles(&PathBuf::from(home).join("Applications"), 1, &mut paths);
    }
    paths
        .iter()
        .filter_map(|path| application_from_bundle(path))
        .collect()
}

fn collect_bundles(directory: &Path, depth: u8, bundles: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        if path.extension().is_some_and(|extension| extension == "app") {
            bundles.push(path);
        } else if depth > 0 && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            collect_bundles(&path, depth - 1, bundles);
        }
    }
}

fn application_from_bundle(path: &Path) -> Option<ApplicationChoice> {
    let name = path.file_stem()?.to_string_lossy().into_owned();
    let icon_source = path.to_path_buf();
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    unsafe {
        let path_string =
            CFStringCreateWithCString(std::ptr::null_mut(), path.as_ptr(), 0x0800_0100);
        if path_string.is_null() {
            return Some(ApplicationChoice::new(name, String::new(), None));
        }
        let url = CFURLCreateWithFileSystemPath(std::ptr::null_mut(), path_string, 0, 1);
        let bundle = if url.is_null() {
            std::ptr::null_mut()
        } else {
            CFBundleCreate(std::ptr::null_mut(), url)
        };
        let result = if bundle.is_null() {
            None
        } else {
            let bundle_id = cf_string(CFBundleGetIdentifier(bundle));
            let executable_url = CFBundleCopyExecutableURL(bundle);
            let executable_path = if executable_url.is_null() {
                std::ptr::null_mut()
            } else {
                CFURLCopyFileSystemPath(executable_url, 0)
            };
            let executable = cf_string(executable_path).unwrap_or_default();
            if !executable_path.is_null() {
                CFRelease(executable_path);
            }
            if !executable_url.is_null() {
                CFRelease(executable_url);
            }
            let mut application = ApplicationChoice::new(name.clone(), executable, bundle_id);
            application.icon_source = Some(icon_source);
            Some(application)
        };
        if !bundle.is_null() {
            CFRelease(bundle);
        }
        if !url.is_null() {
            CFRelease(url);
        }
        CFRelease(path_string);
        Some(result.unwrap_or_else(|| ApplicationChoice::new(name, String::new(), None)))
    }
}

pub fn load_icon(source: &Path) -> Option<ApplicationIcon> {
    static NEXT_TEMP_DIRECTORY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let source = source
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
        .unwrap_or(source);
    let sequence = NEXT_TEMP_DIRECTORY.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let directory =
        std::env::temp_dir().join(format!("hagibis-icon-{}-{sequence}", std::process::id()));
    std::fs::create_dir(&directory).ok()?;
    let result = (|| {
        if let Some(icon) = bundled_icon(source) {
            let output = directory.join("icon.png");
            let mut converted = std::process::Command::new("sips");
            converted
                .args(["-s", "format", "png"])
                .arg(icon)
                .arg("--out")
                .arg(&output);
            if command_succeeds(&mut converted, 2)
                && let Some(icon) = std::fs::read(&output)
                    .ok()
                    .and_then(|bytes| decode_icon(&bytes))
            {
                return Some(icon);
            }
        }
        let file_name = source.file_name()?.to_string_lossy();
        let output = directory.join(format!("{file_name}.png"));
        let mut thumbnail = std::process::Command::new("qlmanage");
        thumbnail
            .arg("-t")
            .arg("-s")
            .arg("96")
            .arg("-o")
            .arg(&directory)
            .arg(source);
        if !command_succeeds(&mut thumbnail, 3) {
            return None;
        }
        decode_icon(&std::fs::read(output).ok()?)
    })();
    let _ = std::fs::remove_dir_all(directory);
    result
}

fn bundled_icon(source: &Path) -> Option<PathBuf> {
    if source
        .extension()
        .is_some_and(|extension| extension == "icns")
    {
        return Some(source.to_path_buf());
    }
    let resources = source.join("Contents/Resources");
    let plist = source.join("Contents/Info.plist");
    for key in ["CFBundleIconFile", "CFBundleIconName"] {
        let output = std::process::Command::new("plutil")
            .args(["-extract", key, "raw", "-o", "-"])
            .arg(&plist)
            .output()
            .ok()?;
        if !output.status.success() {
            continue;
        }
        let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if name.is_empty() {
            continue;
        }
        let mut path = resources.join(name);
        if path.extension().is_none() {
            path.set_extension("icns");
        }
        if path.is_file() {
            return Some(path);
        }
    }
    let mut icons: Vec<PathBuf> = std::fs::read_dir(resources)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "icns")
        })
        .collect();
    icons.sort();
    icons.into_iter().next()
}

fn command_succeeds(command: &mut std::process::Command, seconds: u64) -> bool {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let Ok(mut child) = command.stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn window_owner() -> Option<(i32, String)> {
    unsafe {
        let windows = CGWindowListCopyWindowInfo(1 | 2, 0);
        if windows.is_null() {
            return None;
        }
        let result = (|| {
            for index in 0..CFArrayGetCount(windows) {
                let window = CFArrayGetValueAtIndex(windows, index);
                if number(CFDictionaryGetValue(window, kCGWindowLayer)) != Some(0) {
                    continue;
                }
                let Some(process_id) = number(CFDictionaryGetValue(window, kCGWindowOwnerPID))
                    .filter(|process_id| *process_id > 0)
                else {
                    continue;
                };
                let owner_name = cf_string(CFDictionaryGetValue(window, kCGWindowOwnerName))
                    .unwrap_or_else(|| "Unknown".into());
                return Some((process_id, owner_name));
            }
            None
        })();
        CFRelease(windows);
        result
    }
}

unsafe fn number(value: Ref) -> Option<i32> {
    if value.is_null() {
        return None;
    }
    let mut result = 0_i32;
    (unsafe { CFNumberGetValue(value, 3, (&mut result as *mut i32).cast()) } != 0).then_some(result)
}

unsafe fn cf_string(value: Ref) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let mut buffer = [0_i8; 1024];
    if unsafe {
        CFStringGetCString(
            value,
            buffer.as_mut_ptr(),
            buffer.len() as isize,
            0x0800_0100,
        )
    } == 0
    {
        return None;
    }
    Some(
        unsafe { CStr::from_ptr(buffer.as_ptr()) }
            .to_string_lossy()
            .into_owned(),
    )
}

unsafe fn send(receiver: Ref, selector: &CStr) -> Ref {
    if receiver.is_null() {
        return std::ptr::null_mut();
    }
    let function: unsafe extern "C" fn(Ref, Ref) -> Ref =
        unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
    unsafe { function(receiver, sel_registerName(selector.as_ptr())) }
}

unsafe fn send_pid(receiver: Ref, selector: &CStr, process_id: i32) -> Ref {
    if receiver.is_null() {
        return std::ptr::null_mut();
    }
    let function: unsafe extern "C" fn(Ref, Ref, i32) -> Ref =
        unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
    unsafe { function(receiver, sel_registerName(selector.as_ptr()), process_id) }
}

unsafe fn string(value: Ref) -> Option<String> {
    let value = unsafe { send(value, c"UTF8String") };
    if value.is_null() {
        return None;
    }
    Some(
        unsafe { CStr::from_ptr(value.cast()) }
            .to_string_lossy()
            .into_owned(),
    )
}
