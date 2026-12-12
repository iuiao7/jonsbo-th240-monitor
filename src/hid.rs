//! Standard Windows HID transport for the JONSBO TH-240 display (`VID_5131&PID_2007`).
//!
//! Uses `setupapi.dll` and `hid.dll` directly with overlapped `WriteFile` I/O so no vendor
//! USB DLL (`CyUSB.dll`) or external runtime is required.

use crate::protocol::PAYLOAD_LEN;
use crate::win::{self, Handle};
use std::ptr::null_mut;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Devices::HumanInterfaceDevice::*;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::System::IO::*;

const DEVICE_ID_MATCH: &str = "vid_5131&pid_2007";
const RECONNECT_BACKOFF_MS: u64 = 3000;
const WRITE_TIMEOUT_MS: u32 = 500;

struct HidEndpoint {
    handle: Handle,
    report_buf: Vec<u8>,
    io_event: Handle,
}

/// Manages the connection to one or more connected TH-240 HID endpoints.
#[derive(Default)]
pub struct Th240Display {
    endpoints: Vec<HidEndpoint>,
    next_probe_ms: u64,
    was_opened: bool,
}

impl Th240Display {
    /// Returns `true` when at least one TH-240 HID endpoint is open.
    pub fn is_connected(&self) -> bool {
        !self.endpoints.is_empty()
    }

    /// Sends a 64-byte payload to all open TH-240 endpoints, automatically reconnecting when needed.
    pub fn send(&mut self, payload: &[u8; PAYLOAD_LEN]) -> bool {
        if !self.was_opened {
            let now = win::tick_ms();
            if now < self.next_probe_ms {
                return false;
            }
            self.next_probe_ms = now + RECONNECT_BACKOFF_MS;
            self.discover_and_open();
            self.was_opened = !self.endpoints.is_empty();
        }

        let mut any_sent = false;
        let mut idx = self.endpoints.len();
        while idx > 0 {
            idx -= 1;
            if write_report(&mut self.endpoints[idx], payload) {
                any_sent = true;
            } else {
                // Drop failed handle and reset backoff so transient USB hiccups/resumes recover immediately.
                self.endpoints.remove(idx);
                self.was_opened = false;
                self.next_probe_ms = 0;
            }
        }
        any_sent
    }

    fn discover_and_open(&mut self) {
        unsafe {
            let mut hid_guid = std::mem::zeroed();
            HidD_GetHidGuid(&mut hid_guid);

            let dev_set = SetupDiGetClassDevsW(
                &hid_guid,
                std::ptr::null(),
                null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            );
            if dev_set as isize == -1 {
                return;
            }

            let mut iface_data: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            iface_data.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            let mut detail_buf = vec![0u32; 1024];
            let mut index = 0u32;

            while SetupDiEnumDeviceInterfaces(dev_set, std::ptr::null(), &hid_guid, index, &mut iface_data) != 0 {
                index += 1;
                // SP_DEVICE_INTERFACE_DETAIL_DATA_W starts with cbSize = 8 on 64-bit Windows, 6 on 32-bit.
                detail_buf[0] = if std::mem::size_of::<usize>() == 8 { 8 } else { 6 };
                if SetupDiGetDeviceInterfaceDetailW(
                    dev_set,
                    &iface_data,
                    detail_buf.as_mut_ptr().cast(),
                    (detail_buf.len() * 4) as u32,
                    null_mut(),
                    null_mut(),
                ) == 0
                {
                    continue;
                }

                let path_ptr = (detail_buf.as_ptr() as *const u8).add(4) as *const u16;
                let mut len = 0usize;
                while *path_ptr.add(len) != 0 {
                    len += 1;
                }
                let path_slice = std::slice::from_raw_parts(path_ptr, len + 1);
                let path_lower = String::from_utf16_lossy(&path_slice[..len]).to_ascii_lowercase();
                if !path_lower.contains(DEVICE_ID_MATCH) {
                    continue;
                }

                let Some(handle) = Handle::new(CreateFileW(
                    path_slice.as_ptr(),
                    GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    null_mut(),
                )) else {
                    continue;
                };

                let report_len = output_report_length(&handle);
                if report_len < 2 {
                    continue;
                }

                let Some(io_event) = Handle::new(CreateEventW(std::ptr::null(), 1, 0, std::ptr::null())) else {
                    continue;
                };

                self.endpoints.push(HidEndpoint {
                    handle,
                    report_buf: vec![0u8; report_len],
                    io_event,
                });
            }

            SetupDiDestroyDeviceInfoList(dev_set);
        }
    }
}

fn output_report_length(handle: &Handle) -> usize {
    unsafe {
        let mut preparsed = 0isize;
        if HidD_GetPreparsedData(handle.raw(), &mut preparsed) == 0 {
            return 0;
        }
        let mut caps: HIDP_CAPS = std::mem::zeroed();
        let ok = HidP_GetCaps(preparsed, &mut caps) == HIDP_STATUS_SUCCESS;
        HidD_FreePreparsedData(preparsed);
        if ok {
            caps.OutputReportByteLength as usize
        } else {
            0
        }
    }
}

fn write_report(ep: &mut HidEndpoint, payload: &[u8; PAYLOAD_LEN]) -> bool {
    // Byte 0 is always the Windows HID Report ID (0x00).
    ep.report_buf.fill(0);
    let copy_len = payload.len().min(ep.report_buf.len() - 1);
    ep.report_buf[1..1 + copy_len].copy_from_slice(&payload[..copy_len]);

    unsafe {
        ResetEvent(ep.io_event.raw());
        let mut ov: OVERLAPPED = std::mem::zeroed();
        ov.hEvent = ep.io_event.raw();

        if WriteFile(
            ep.handle.raw(),
            ep.report_buf.as_ptr(),
            ep.report_buf.len() as u32,
            null_mut(),
            &mut ov,
        ) != 0
        {
            return true;
        }

        if win::last_error() != ERROR_IO_PENDING {
            return false;
        }

        let mut transferred = 0u32;
        if WaitForSingleObject(ep.io_event.raw(), WRITE_TIMEOUT_MS) != WAIT_OBJECT_0 {
            CancelIoEx(ep.handle.raw(), &ov);
            GetOverlappedResult(ep.handle.raw(), &ov, &mut transferred, 1);
            return false;
        }
        GetOverlappedResult(ep.handle.raw(), &ov, &mut transferred, 0) != 0
    }
}
