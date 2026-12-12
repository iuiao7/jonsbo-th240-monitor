//! Direct `DeviceIoControl` client for the signed `PawnIO` kernel driver (`\\?\GLOBALROOT\Device\PawnIO`).
//!
//! Embeds the signed LGPL-2.1 PawnIO modules (`AMDFamily17.bin` and `IntelMSR.bin`) so no
//! external DLL or temporary `.sys` extraction is required at runtime.

use crate::win::{self, wide, Handle};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::IO::DeviceIoControl;

pub const AMD_FAMILY_17_BLOB: &[u8] = include_bytes!("../vendor/pawnio-modules/AMDFamily17.bin");
pub const INTEL_MSR_BLOB: &[u8] = include_bytes!("../vendor/pawnio-modules/IntelMSR.bin");

const DEVICE_TYPE: u32 = 41394 << 16;
const IOCTL_LOAD_BINARY: u32 = DEVICE_TYPE | (0x821 << 2);
const IOCTL_EXECUTE: u32 = DEVICE_TYPE | (0x841 << 2);
const FN_NAME_LENGTH: usize = 32;

/// Outcome of opening and loading a PawnIO module.
pub enum OpenError {
    NotInstalled,
    AccessDenied,
    LoadFailed,
}

/// Returns `true` when the `PawnIO` driver service exists in the Windows registry.
pub fn is_driver_installed() -> bool {
    win::hklm_key_exists(r"SYSTEM\CurrentControlSet\Services\PawnIO")
}

/// One loaded PawnIO module instance.
pub struct PawnIoModule {
    handle: Handle,
}

impl PawnIoModule {
    /// Opens the PawnIO device and loads the given signed module binary.
    pub fn load(blob: &[u8]) -> Result<Self, OpenError> {
        let dev_path = wide(r"\\?\GLOBALROOT\Device\PawnIO");
        let raw = unsafe {
            CreateFileW(
                dev_path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        let Some(handle) = Handle::new(raw) else {
            return match win::last_error() {
                ERROR_ACCESS_DENIED => Err(OpenError::AccessDenied),
                _ => Err(OpenError::NotInstalled),
            };
        };

        let loaded = unsafe {
            DeviceIoControl(
                handle.raw(),
                IOCTL_LOAD_BINARY,
                blob.as_ptr().cast(),
                blob.len() as u32,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            )
        } != 0;

        if loaded {
            Ok(Self { handle })
        } else {
            Err(OpenError::LoadFailed)
        }
    }

    /// Executes an exported function inside the loaded PawnIO module.
    pub fn execute(&self, fn_name: &str, input: &[u64], out_len: usize) -> Option<Vec<u64>> {
        let mut in_buf = vec![0u8; FN_NAME_LENGTH + input.len() * 8];
        let name_len = fn_name.len().min(FN_NAME_LENGTH - 1);
        in_buf[..name_len].copy_from_slice(&fn_name.as_bytes()[..name_len]);
        for (i, val) in input.iter().enumerate() {
            let offset = FN_NAME_LENGTH + i * 8;
            in_buf[offset..offset + 8].copy_from_slice(&val.to_le_bytes());
        }

        let mut out_buf = vec![0u64; out_len];
        let mut bytes_returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                self.handle.raw(),
                IOCTL_EXECUTE,
                in_buf.as_ptr().cast(),
                in_buf.len() as u32,
                out_buf.as_mut_ptr().cast(),
                (out_len * 8) as u32,
                &mut bytes_returned,
                null_mut(),
            )
        } != 0;

        if ok && (bytes_returned as usize) >= out_len * 8 {
            Some(out_buf)
        } else {
            None
        }
    }

    /// Reads an x86 Model-Specific Register (MSR) on the current thread's processor.
    pub fn read_msr(&self, msr: u32) -> Option<u64> {
        self.execute("ioctl_read_msr", &[msr as u64], 1).map(|out| out[0])
    }

    /// Reads a 32-bit AMD System Management Network (SMN) register.
    pub fn read_smn(&self, offset: u32) -> Option<u32> {
        self.execute("ioctl_read_smn", &[offset as u64], 1)
            .map(|out| out[0] as u32)
    }
}

/// Cross-process mutex (`Global\Access_PCI`) used by hardware monitors to serialize PCI/SMN access.
pub struct PciMutex(Option<Handle>);

impl PciMutex {
    /// Opens or creates the shared `Global\Access_PCI` mutex.
    pub fn open() -> Self {
        let name = wide("Global\\Access_PCI");
        let mut h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if h.is_null() {
            h = unsafe { OpenMutexW(SYNCHRONIZE, 0, name.as_ptr()) };
        }
        Self(Handle::new(h))
    }

    /// Executes `f` while holding `Global\Access_PCI` (up to a 10 ms wait).
    pub fn with<T>(&self, f: impl FnOnce() -> T) -> Option<T> {
        let Some(handle) = &self.0 else {
            return Some(f());
        };
        let wait = unsafe { WaitForSingleObject(handle.raw(), 10) };
        if wait != WAIT_OBJECT_0 && wait != WAIT_ABANDONED {
            return None;
        }
        let result = f();
        unsafe { ReleaseMutex(handle.raw()) };
        Some(result)
    }
}
