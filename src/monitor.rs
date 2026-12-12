//! Background monitoring loop connecting `CpuTempReader` to `Th240Display`.
//!
//! Decouples CPU temperature sampling (per configured interval, e.g. 1000 ms) from the
//! USB HID keepalive write cadence (200 ms, matching `JONSBO PC Monitor`'s `Thread_Send`)
//! so the TH-240 firmware never hits a display refresh timeout while CPU load stays near zero.

use jonsbo_th240_monitor::config::Config;
use jonsbo_th240_monitor::cpu_temp::{CpuTempReader, TempStatus};
use jonsbo_th240_monitor::hid::Th240Display;
use jonsbo_th240_monitor::protocol::{self, Clock, PAYLOAD_LEN};
use jonsbo_th240_monitor::win;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

const HID_KEEPALIVE_MS: u64 = 200;

/// Live status snapshot read by the tray UI.
#[derive(Clone, Debug)]
pub struct MonitorSnapshot {
    pub cpu_name: String,
    pub temp_status: TempStatus,
    pub device_connected: bool,
    pub paused: bool,
}

struct SharedInner {
    config: Config,
    snapshot: MonitorSnapshot,
    stop_requested: bool,
    wake_seq: u64,
}

/// Thread-safe handle shared between the background monitor loop and the Win32 tray thread.
pub struct MonitorController {
    inner: Mutex<SharedInner>,
    wake_cv: Condvar,
}

impl MonitorController {
    fn new(config: Config, cpu_name: String) -> Self {
        Self {
            inner: Mutex::new(SharedInner {
                config,
                snapshot: MonitorSnapshot {
                    cpu_name,
                    temp_status: TempStatus::ReadFailed,
                    device_connected: false,
                    paused: config.paused,
                },
                stop_requested: false,
                wake_seq: 0,
            }),
            wake_cv: Condvar::new(),
        }
    }

    /// Returns a copy of the current configuration.
    pub fn config(&self) -> Config {
        self.inner.lock().unwrap().config
    }

    /// Returns a copy of the latest telemetry & device connection snapshot.
    pub fn snapshot(&self) -> MonitorSnapshot {
        self.inner.lock().unwrap().snapshot.clone()
    }

    /// Updates user configuration, persists it, and wakes the worker thread immediately.
    pub fn update_config(&self, mutate: impl FnOnce(&mut Config)) {
        let mut guard = self.inner.lock().unwrap();
        mutate(&mut guard.config);
        let cfg = guard.config;
        guard.snapshot.paused = cfg.paused;
        guard.wake_seq = guard.wake_seq.wrapping_add(1);
        drop(guard);

        cfg.save();
        self.wake_cv.notify_all();
    }

    fn request_stop(&self) {
        let mut guard = self.inner.lock().unwrap();
        guard.stop_requested = true;
        guard.wake_seq = guard.wake_seq.wrapping_add(1);
        self.wake_cv.notify_all();
    }
}

/// Owns the running monitor thread and shuts it down cleanly on drop.
pub struct MonitorHandle {
    pub controller: Arc<MonitorController>,
    worker: Option<JoinHandle<()>>,
}

impl MonitorHandle {
    /// Spawns the background temperature polling + HID writer thread.
    pub fn start(config: Config, on_update: impl Fn() + Send + 'static) -> Self {
        let reader = CpuTempReader::new();
        let controller = Arc::new(MonitorController::new(config, reader.cpu_name().to_string()));
        let ctrl_clone = Arc::clone(&controller);

        let worker = std::thread::spawn(move || {
            run_loop(ctrl_clone, reader, on_update);
        });

        Self {
            controller,
            worker: Some(worker),
        }
    }

    /// Stops the worker thread, letting it send the idle/off packet before returning.
    pub fn stop(mut self) {
        self.controller.request_stop();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MonitorHandle {
    fn drop(&mut self) {
        self.controller.request_stop();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn local_clock() -> Clock {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    Clock {
        year: st.wYear,
        month: st.wMonth as u8,
        day: st.wDay as u8,
        hour: st.wHour as u8,
        minute: st.wMinute as u8,
        second: st.wSecond as u8,
        weekday: st.wDayOfWeek as u8,
    }
}

fn run_loop(ctrl: Arc<MonitorController>, mut reader: CpuTempReader, on_update: impl Fn()) {
    let mut display = Th240Display::default();
    let mut packet = [0u8; PAYLOAD_LEN];
    let mut was_paused = false;
    let mut temp_status = TempStatus::ReadFailed;
    let mut next_sample_ms = 0u64;
    let mut last_seq = u64::MAX;

    loop {
        let (cfg, stop, seq) = {
            let guard = ctrl.inner.lock().unwrap();
            (guard.config, guard.stop_requested, guard.wake_seq)
        };
        if stop {
            break;
        }

        let now = win::tick_ms();
        let sampled = now >= next_sample_ms || seq != last_seq;
        if sampled {
            temp_status = reader.read_celsius();
            next_sample_ms = now + cfg.interval_ms.max(250);
            last_seq = seq;
        }

        let connected = if cfg.paused {
            if !was_paused && display.is_connected() {
                protocol::build_off_packet(&mut packet);
                display.send(&packet);
            }
            display.is_connected()
        } else {
            let celsius = match temp_status {
                TempStatus::Ok(c) => c,
                _ => f64::NAN,
            };
            protocol::build_temp_packet(&mut packet, celsius, &local_clock());
            display.send(&packet)
        };
        was_paused = cfg.paused;

        if sampled {
            {
                let mut guard = ctrl.inner.lock().unwrap();
                guard.snapshot.temp_status = temp_status;
                guard.snapshot.device_connected = connected;
                guard.snapshot.paused = cfg.paused;
            }
            on_update();
        }

        let guard = ctrl.inner.lock().unwrap();
        let timeout = Duration::from_millis(if cfg.paused {
            cfg.interval_ms.max(250)
        } else {
            HID_KEEPALIVE_MS
        });
        let (g, _) = ctrl
            .wake_cv
            .wait_timeout_while(guard, timeout, |s| !s.stop_requested && s.wake_seq == seq)
            .unwrap();
        if g.stop_requested {
            break;
        }
    }

    if display.is_connected() {
        protocol::build_off_packet(&mut packet);
        display.send(&packet);
    }
}
