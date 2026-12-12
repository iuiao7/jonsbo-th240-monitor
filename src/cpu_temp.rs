//! Lightweight CPU package temperature reader powered by PawnIO.
//!
//! Supports AMD Ryzen (Zen 1–5, including Family `0x1A` such as Ryzen 7 9800X3D) via SMN
//! `THM_TCON_CUR_TMP` and Intel Core processors via `MSR_TEMPERATURE_TARGET` + `IA32_THERM_STATUS`.

use crate::pawnio::{self, OpenError, PawnIoModule, PciMutex};
use windows_sys::Win32::System::SystemInformation::*;
use windows_sys::Win32::System::Threading::*;

const AMD_THM_TCON_CUR_TMP: u32 = 0x0005_9800;
const AMD_TEMP_RANGE_SEL: u32 = 1 << 19;
const AMD_TEMP_TJ_SEL: u32 = 0b11 << 16;

const INTEL_TEMPERATURE_TARGET: u32 = 0x1A2;
const INTEL_THERM_STATUS: u32 = 0x19C;
const INTEL_PACKAGE_THERM_STATUS: u32 = 0x1B1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CpuVendor {
    Amd,
    Intel,
    Other,
}

#[derive(Clone, Debug)]
pub struct CpuIdentity {
    pub vendor: CpuVendor,
    pub family: u32,
    pub name: String,
}

/// Current status of CPU temperature acquisition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TempStatus {
    Ok(f64),
    PawnIoMissing,
    AccessDenied,
    UnsupportedCpu,
    ReadFailed,
}

struct CoreAffinity {
    group: u16,
    first_mask: usize,
}

/// Stateful CPU temperature reader.
pub struct CpuTempReader {
    identity: CpuIdentity,
    module: Option<PawnIoModule>,
    init_status: Option<TempStatus>,
    pci_mutex: PciMutex,
    cores: Vec<CoreAffinity>,
    intel_tjmax: f64,
    amd_offset: f64,
}

impl CpuTempReader {
    /// Identifies the CPU and opens the matching PawnIO module when supported.
    pub fn new() -> Self {
        let identity = identify_cpu();
        let pci_mutex = PciMutex::open();
        let cores = enumerate_cores();
        let amd_offset = amd_tdie_offset(&identity);

        let (module, init_status) = match identity.vendor {
            CpuVendor::Amd if matches!(identity.family, 0x17 | 0x19 | 0x1A) => {
                load_module(pawnio::AMD_FAMILY_17_BLOB)
            }
            CpuVendor::Intel if identity.family == 6 => load_module(pawnio::INTEL_MSR_BLOB),
            _ => (None, Some(TempStatus::UnsupportedCpu)),
        };

        let intel_tjmax = if identity.vendor == CpuVendor::Intel {
            module
                .as_ref()
                .and_then(|m| m.read_msr(INTEL_TEMPERATURE_TARGET))
                .map(|v| ((v >> 16) & 0xFF) as f64)
                .filter(|&t| t > 50.0 && t < 130.0)
                .unwrap_or(100.0)
        } else {
            100.0
        };

        Self {
            identity,
            module,
            init_status,
            pci_mutex,
            cores,
            intel_tjmax,
            amd_offset,
        }
    }

    /// Returns the detected CPU brand string.
    pub fn cpu_name(&self) -> &str {
        &self.identity.name
    }

    /// Reads the current CPU package temperature in Celsius.
    pub fn read_celsius(&mut self) -> TempStatus {
        if let Some(err) = self.init_status {
            // Re-probe if PawnIO was missing initially (e.g. user installed it while running).
            if err == TempStatus::PawnIoMissing && pawnio::is_driver_installed() {
                let (module, status) = match self.identity.vendor {
                    CpuVendor::Amd => load_module(pawnio::AMD_FAMILY_17_BLOB),
                    CpuVendor::Intel => load_module(pawnio::INTEL_MSR_BLOB),
                    CpuVendor::Other => (None, Some(TempStatus::UnsupportedCpu)),
                };
                self.module = module;
                self.init_status = status;
            }
            if let Some(still_err) = self.init_status {
                return still_err;
            }
        }

        let Some(module) = &self.module else {
            return TempStatus::UnsupportedCpu;
        };

        match self.identity.vendor {
            CpuVendor::Amd => self
                .pci_mutex
                .with(|| module.read_smn(AMD_THM_TCON_CUR_TMP))
                .flatten()
                .map(|raw| decode_amd_tctl(raw) + self.amd_offset)
                .filter(|t| t.is_finite() && *t > -20.0 && *t < 150.0)
                .map(TempStatus::Ok)
                .unwrap_or(TempStatus::ReadFailed),
            CpuVendor::Intel => read_intel_package_temp(module, &self.cores, self.intel_tjmax)
                .map(TempStatus::Ok)
                .unwrap_or(TempStatus::ReadFailed),
            CpuVendor::Other => TempStatus::UnsupportedCpu,
        }
    }
}

fn load_module(blob: &[u8]) -> (Option<PawnIoModule>, Option<TempStatus>) {
    match PawnIoModule::load(blob) {
        Ok(module) => (Some(module), None),
        Err(OpenError::AccessDenied) => (None, Some(TempStatus::AccessDenied)),
        Err(OpenError::NotInstalled) | Err(OpenError::LoadFailed) => {
            if pawnio::is_driver_installed() {
                (None, Some(TempStatus::ReadFailed))
            } else {
                (None, Some(TempStatus::PawnIoMissing))
            }
        }
    }
}

/// Decodes `AMD_THM_TCON_CUR_TMP` (`0x0005_9800`) into °C following Linux `k10temp`.
pub fn decode_amd_tctl(raw: u32) -> f64 {
    let mut tctl = ((raw >> 21) * 125) as f64 * 0.001;
    let offset_49 = (raw & AMD_TEMP_RANGE_SEL) != 0 || (raw & AMD_TEMP_TJ_SEL) == AMD_TEMP_TJ_SEL;
    if offset_49 {
        tctl -= 49.0;
    }
    tctl
}

fn amd_tdie_offset(id: &CpuIdentity) -> f64 {
    if id.vendor != CpuVendor::Amd {
        return 0.0;
    }
    let name = &id.name;
    if name.contains("1600X") || name.contains("1700X") || name.contains("1800X") {
        -20.0
    } else if name.contains("Threadripper 19") || name.contains("Threadripper 29") {
        -27.0
    } else if name.contains("2700X") {
        -10.0
    } else {
        0.0
    }
}

fn read_intel_package_temp(module: &PawnIoModule, cores: &[CoreAffinity], tjmax: f64) -> Option<f64> {
    if let Some(pkg) = module.read_msr(INTEL_PACKAGE_THERM_STATUS) {
        if (pkg & 0x8000_0000) != 0 {
            let digital_readout = ((pkg >> 16) & 0x7F) as f64;
            return Some(tjmax - digital_readout);
        }
    }

    let mut max_temp: Option<f64> = None;
    on_each_core(cores, || {
        if let Some(val) = module.read_msr(INTEL_THERM_STATUS) {
            if (val & 0x8000_0000) != 0 {
                let t = tjmax - ((val >> 16) & 0x7F) as f64;
                max_temp = Some(max_temp.map_or(t, |cur| cur.max(t)));
            }
        }
    });
    max_temp
}

/// Identifies CPU vendor, extended family, and brand string via `cpuid`.
pub fn identify_cpu() -> CpuIdentity {
    #[cfg(target_arch = "x86_64")]
    {
        use core::arch::x86_64::__cpuid;
        let leaf0 = __cpuid(0);
        let mut vendor_bytes = [0u8; 12];
        vendor_bytes[0..4].copy_from_slice(&leaf0.ebx.to_le_bytes());
        vendor_bytes[4..8].copy_from_slice(&leaf0.edx.to_le_bytes());
        vendor_bytes[8..12].copy_from_slice(&leaf0.ecx.to_le_bytes());
        let vendor = match &vendor_bytes {
            b"AuthenticAMD" => CpuVendor::Amd,
            b"GenuineIntel" => CpuVendor::Intel,
            _ => CpuVendor::Other,
        };

        let eax1 = __cpuid(1).eax;
        let base_family = (eax1 >> 8) & 0xF;
        let family = if base_family == 0xF {
            base_family + ((eax1 >> 20) & 0xFF)
        } else {
            base_family
        };

        let mut brand = Vec::with_capacity(48);
        if __cpuid(0x8000_0000).eax >= 0x8000_0004 {
            for leaf in 0x8000_0002u32..=0x8000_0004 {
                let res = __cpuid(leaf);
                for reg in [res.eax, res.ebx, res.ecx, res.edx] {
                    brand.extend_from_slice(&reg.to_le_bytes());
                }
            }
        }
        let name = String::from_utf8_lossy(&brand)
            .trim_matches(|c: char| c == '\0' || c.is_whitespace())
            .to_string();

        CpuIdentity {
            vendor,
            family,
            name: if name.is_empty() { "CPU".into() } else { name },
        }
    }

    #[cfg(not(target_arch = "x86_64"))]
    CpuIdentity {
        vendor: CpuVendor::Other,
        family: 0,
        name: "CPU".into(),
    }
}

fn enumerate_cores() -> Vec<CoreAffinity> {
    let mut len = 0u32;
    unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut len) };
    if len == 0 {
        return Vec::new();
    }

    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    if unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, buf.as_mut_ptr().cast(), &mut len) } == 0 {
        return Vec::new();
    }

    let mut cores = Vec::new();
    let base = buf.as_ptr() as *const u8;
    let mut offset = 0usize;
    while offset < len as usize {
        let info = unsafe { &*(base.add(offset) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX) };
        if info.Relationship == RelationProcessorCore {
            let group_mask = unsafe { info.Anonymous.Processor.GroupMask[0] };
            if group_mask.Mask != 0 {
                cores.push(CoreAffinity {
                    group: group_mask.Group,
                    first_mask: 1usize << group_mask.Mask.trailing_zeros(),
                });
            }
        }
        if info.Size == 0 {
            break;
        }
        offset += info.Size as usize;
    }
    cores
}

fn on_each_core(cores: &[CoreAffinity], mut f: impl FnMut()) {
    unsafe {
        let thread = GetCurrentThread();
        let mut prev: GROUP_AFFINITY = std::mem::zeroed();
        let mut saved_prev = false;

        for core in cores {
            let mut target: GROUP_AFFINITY = std::mem::zeroed();
            target.Group = core.group;
            target.Mask = core.first_mask;

            let ok = if saved_prev {
                SetThreadGroupAffinity(thread, &target, std::ptr::null_mut())
            } else {
                saved_prev = true;
                SetThreadGroupAffinity(thread, &target, &mut prev)
            };
            if ok != 0 {
                f();
            }
        }

        if saved_prev {
            SetThreadGroupAffinity(thread, &prev, std::ptr::null_mut());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_amd_tctl_with_and_without_offset() {
        // 50.0°C = 400 * 0.125°C -> raw = 400 << 21
        assert!((decode_amd_tctl(400 << 21) - 50.0).abs() < 1e-6);

        // With RANGE_SEL (bit 19), 99.0°C raw becomes 50.0°C after -49.0°C offset.
        let raw_with_offset = ((99 * 8) << 21) | AMD_TEMP_RANGE_SEL;
        assert!((decode_amd_tctl(raw_with_offset) - 50.0).abs() < 1e-6);
    }
}
