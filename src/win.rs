//! Lightweight Win32 utility helpers: RAII handle management, UTF-16 conversion,
//! registry checks, theme detection, and executable path lookup.

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// RAII wrapper around a Win32 `HANDLE` that closes non-null/valid handles on drop.
pub struct Handle(HANDLE);

unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Handle {
    /// Wraps a raw handle, returning `None` if it is null or `INVALID_HANDLE_VALUE`.
    pub fn new(raw: HANDLE) -> Option<Self> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(raw))
        }
    }

    /// Returns the underlying raw Win32 handle.
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Encodes a Rust `&str` as a null-terminated UTF-16 buffer for Win32 `*W` APIs.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Returns the current Win32 error code from `GetLastError`.
pub fn last_error() -> u32 {
    unsafe { GetLastError() }
}

/// Returns monotonic milliseconds since system boot.
pub fn tick_ms() -> u64 {
    unsafe { GetTickCount64() }
}

/// Returns the full path of the running executable.
pub fn exe_path() -> PathBuf {
    let mut buf = vec![0u16; 1024];
    let len = unsafe { GetModuleFileNameW(null_mut(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len == 0 {
        return std::env::current_exe().unwrap_or_default();
    }
    PathBuf::from(String::from_utf16_lossy(&buf[..len]))
}

/// Returns the directory containing the running executable.
pub fn exe_dir() -> PathBuf {
    exe_path()
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Checks whether a registry key exists under `HKEY_LOCAL_MACHINE`.
pub fn hklm_key_exists(subkey: &str) -> bool {
    let key_w = wide(subkey);
    let mut hkey: HKEY = null_mut();
    let status = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, key_w.as_ptr(), 0, KEY_READ, &mut hkey) };
    if status == ERROR_SUCCESS {
        unsafe { RegCloseKey(hkey) };
        true
    } else {
        false
    }
}

/// Detects whether Windows apps are currently configured to use Dark Mode.
pub fn is_windows_dark_mode() -> bool {
    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = wide("AppsUseLightTheme");
    let mut hkey: HKEY = null_mut();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) } != ERROR_SUCCESS {
        return true;
    }
    let mut data: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            value.as_ptr(),
            null_mut(),
            null_mut(),
            (&mut data as *mut u32).cast::<u8>(),
            &mut size,
        )
    };
    unsafe { RegCloseKey(hkey) };
    status != ERROR_SUCCESS || data == 0
}

/// Applies light/dark theme styling to native Win32 popup menus (Windows 10 1903+).
pub fn apply_menu_theme(dark: bool) {
    unsafe {
        let name = wide("uxtheme.dll");
        let lib = LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if lib.is_null() {
            return;
        }
        // Ordinal 135: SetPreferredAppMode (2 = ForceDark, 3 = ForceLight).
        if let Some(func) = GetProcAddress(lib, 135usize as *const u8) {
            let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(func);
            set_mode(if dark { 2 } else { 3 });
        }
        // Ordinal 136: FlushMenuThemes.
        if let Some(func) = GetProcAddress(lib, 136usize as *const u8) {
            let flush: unsafe extern "system" fn() = std::mem::transmute(func);
            flush();
        }
        FreeLibrary(lib);
    }
}

/// Shows a modal Win32 message box.
pub fn show_message_box(title: &str, body: &str, is_error: bool) {
    let title_w = wide(title);
    let body_w = wide(body);
    let flags = MB_OK | if is_error { MB_ICONERROR } else { MB_ICONINFORMATION };
    unsafe {
        MessageBoxW(null_mut(), body_w.as_ptr(), title_w.as_ptr(), flags);
    }
}

/// Converts an arbitrary pointer to `*mut c_void` cleanly when invoking Win32 APIs.
#[allow(dead_code)]
pub fn as_void_ptr<T>(p: *mut T) -> *mut c_void {
    p.cast()
}
