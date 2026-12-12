//! Entry point for `jonsbo-th240-monitor`.
//!
//! Runs as a single-instance Windows system tray utility (`windows_subsystem = "windows"`).
//! Supports `--probe` (attaches to parent console if present) to verify CPU temperature and
//! TH-240 HID connectivity in one shot without launching the tray loop.

#![cfg_attr(not(test), windows_subsystem = "windows")]

mod monitor;
mod tray;

use jonsbo_th240_monitor::config::Config;
use jonsbo_th240_monitor::cpu_temp::{CpuTempReader, TempStatus};
use jonsbo_th240_monitor::hid::Th240Display;
use jonsbo_th240_monitor::protocol::{self, Clock, PAYLOAD_LEN};
use jonsbo_th240_monitor::win;
use std::fs::OpenOptions;
use std::io::Write;
use windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS;
use windows_sys::Win32::System::Threading::CreateMutexW;

const INSTANCE_MUTEX: &str = "Global\\JonsboTh240Monitor.Instance";

fn main() {
    std::panic::set_hook(Box::new(|info| {
        log_crash(&info.to_string());
    }));

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--probe") {
        let out_path = args
            .windows(2)
            .find(|w| w[0] == "--probe-out")
            .map(|w| w[1].as_str());
        std::process::exit(run_probe(out_path));
    }

    let mutex_name = win::wide(INSTANCE_MUTEX);
    let handle = unsafe { CreateMutexW(std::ptr::null(), 1, mutex_name.as_ptr()) };
    let err = win::last_error();
    let Some(_instance_guard) = win::Handle::new(handle) else {
        win::show_message_box("JONSBO TH-240 Monitor", "程序已经在后台运行中。", false);
        return;
    };
    if err == ERROR_ALREADY_EXISTS {
        win::show_message_box("JONSBO TH-240 Monitor", "程序已经在后台托盘运行中。", false);
        return;
    }

    let config = Config::load();
    tray::run(config);
}

fn run_probe(out_path: Option<&str>) -> i32 {
    let mut reader = CpuTempReader::new();
    let status = reader.read_celsius();
    let mut display = Th240Display::default();
    let mut pkt = [0u8; PAYLOAD_LEN];
    let celsius = match status {
        TempStatus::Ok(c) => c,
        _ => f64::NAN,
    };
    protocol::build_temp_packet(&mut pkt, celsius, &Clock::default());
    let sent = display.send(&pkt);

    let report = format!(
        "cpu={}\ntemp_status={:?}\nhid_connected={}\nhid_sent={}\npacket_head={:02X?}\n",
        reader.cpu_name(),
        status,
        display.is_connected(),
        sent,
        &pkt[..8]
    );
    if let Some(path) = out_path {
        let _ = std::fs::write(path, &report);
    }
    if matches!(status, TempStatus::Ok(_)) && sent {
        0
    } else {
        1
    }
}

fn log_crash(msg: &str) {
    let log_path = win::exe_dir().join("jonsbo-th240-monitor.crash.log");
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = writeln!(file, "{msg}");
    }
}
