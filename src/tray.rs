//! Native Win32 system tray icon, dynamic tooltip, and popup context menu.

use crate::monitor::{MonitorController, MonitorHandle, MonitorSnapshot};
use jonsbo_th240_monitor::autostart;
use jonsbo_th240_monitor::config::{Config, INTERVAL_CHOICES_MS};
use jonsbo_th240_monitor::cpu_temp::TempStatus;
use jonsbo_th240_monitor::win;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TRAY_CLASS: &str = "JonsboTh240Monitor.Tray";
const TRAY_TITLE: &str = "JONSBO TH-240 Monitor";
const TRAY_ICON_ID: u32 = 1;

const WM_APP_TRAY: u32 = WM_APP + 10;
const WM_APP_UPDATE_TIP: u32 = WM_APP + 11;
const WM_APP_EXIT: u32 = WM_APP + 12;
const NIN_SELECT: u32 = WM_USER;
const NIN_KEYSELECT: u32 = WM_USER + 1;

const CMD_AUTOSTART: usize = 1;
const CMD_PAUSED: usize = 2;
const CMD_EXIT: usize = 3;
const CMD_INTERVAL_BASE: usize = 100;

static CONTROLLER: OnceLock<Arc<MonitorController>> = OnceLock::new();
static MONITOR_GUARD: Mutex<Option<MonitorHandle>> = Mutex::new(None);
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED_MSG: OnceLock<u32> = OnceLock::new();

/// Runs the tray message loop until the user exits or the Windows session ends.
pub fn run(config: Config) {
    win::apply_menu_theme(win::is_windows_dark_mode());
    autostart::sync_if_needed(config.autostart);

    let monitor = MonitorHandle::start(config, || {
        let hwnd = TRAY_HWND.load(Ordering::SeqCst) as HWND;
        if !hwnd.is_null() {
            unsafe { PostMessageW(hwnd, WM_APP_UPDATE_TIP, 0, 0) };
        }
    });
    let _ = CONTROLLER.set(Arc::clone(&monitor.controller));
    *MONITOR_GUARD.lock().unwrap() = Some(monitor);

    unsafe {
        let class_w = win::wide(TRAY_CLASS);
        let title_w = win::wide(TRAY_TITLE);
        let hinst = GetModuleHandleW(null_mut());

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinst,
            lpszClassName: class_w.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);

        let tb_msg = win::wide("TaskbarCreated");
        let _ = TASKBAR_CREATED_MSG.set(RegisterWindowMessageW(tb_msg.as_ptr()));

        // Hidden top-level window (not HWND_MESSAGE) so we receive TaskbarCreated and WM_ENDSESSION.
        let hwnd = CreateWindowExW(
            0,
            class_w.as_ptr(),
            title_w.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinst,
            null_mut(),
        );
        TRAY_HWND.store(hwnd as isize, Ordering::SeqCst);
        add_tray_icon(hwnd);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        remove_tray_icon(hwnd);
        DestroyWindow(hwnd);
    }

    if let Some(handle) = MONITOR_GUARD.lock().unwrap().take() {
        handle.stop();
    }
}

unsafe extern "system" fn tray_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if Some(&msg) == TASKBAR_CREATED_MSG.get() {
        add_tray_icon(hwnd);
        return 0;
    }

    match msg {
        WM_APP_TRAY => {
            let event = (lp as u32) & 0xFFFF;
            if matches!(event, WM_RBUTTONUP | WM_LBUTTONUP | WM_CONTEXTMENU | NIN_SELECT | NIN_KEYSELECT) {
                show_context_menu(hwnd);
            }
            0
        }
        WM_APP_UPDATE_TIP => {
            update_tray_tooltip(hwnd);
            0
        }
        WM_SETTINGCHANGE => {
            win::apply_menu_theme(win::is_windows_dark_mode());
            0
        }
        WM_APP_EXIT | WM_CLOSE => {
            PostQuitMessage(0);
            0
        }
        WM_QUERYENDSESSION => 1,
        WM_ENDSESSION if wp != 0 => {
            if let Some(handle) = MONITOR_GUARD.lock().unwrap().take() {
                handle.stop();
            }
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn load_small_app_icon() -> HICON {
    unsafe {
        let cx = GetSystemMetrics(SM_CXSMICON);
        let cy = GetSystemMetrics(SM_CYSMICON);
        LoadImageW(
            GetModuleHandleW(null_mut()),
            1usize as *const u16,
            IMAGE_ICON,
            cx,
            cy,
            LR_DEFAULTCOLOR,
        ) as HICON
    }
}

fn make_notify_icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid
}

fn write_tip(nid: &mut NOTIFYICONDATAW, text: &str) {
    let wide = win::wide(text);
    let max_copy = wide.len().min(nid.szTip.len() - 1);
    nid.szTip.fill(0);
    nid.szTip[..max_copy].copy_from_slice(&wide[..max_copy]);
}

unsafe fn add_tray_icon(hwnd: HWND) {
    let mut nid = make_notify_icon_data(hwnd);
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_APP_TRAY;
    nid.hIcon = load_small_app_icon();
    write_tip(&mut nid, TRAY_TITLE);
    Shell_NotifyIconW(NIM_ADD, &nid);

    nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    Shell_NotifyIconW(NIM_SETVERSION, &nid);
}

unsafe fn update_tray_tooltip(hwnd: HWND) {
    let Some(ctrl) = CONTROLLER.get() else {
        return;
    };
    let snap = ctrl.snapshot();
    let tip = format_tooltip(&snap);

    let mut nid = make_notify_icon_data(hwnd);
    nid.uFlags = NIF_TIP;
    write_tip(&mut nid, &tip);
    Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let nid = make_notify_icon_data(hwnd);
    Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn show_context_menu(hwnd: HWND) {
    let Some(ctrl) = CONTROLLER.get() else {
        return;
    };
    let cfg = ctrl.config();
    let snap = ctrl.snapshot();
    let autostart_on = autostart::is_enabled_for_current_exe();

    let menu = CreatePopupMenu();
    let interval_menu = CreatePopupMenu();

    let status_line = format_status_line(&snap);
    append_item(menu, MF_STRING | MF_GRAYED, 0, &status_line);
    append_item(menu, MF_SEPARATOR, 0, "");

    append_item(
        menu,
        MF_STRING | if autostart_on { MF_CHECKED } else { 0 },
        CMD_AUTOSTART,
        "开机自启动",
    );
    append_item(
        menu,
        MF_STRING | if cfg.paused { MF_CHECKED } else { 0 },
        CMD_PAUSED,
        "暂停显示",
    );

    for (idx, &ms) in INTERVAL_CHOICES_MS.iter().enumerate() {
        let label = match ms {
            500 => "0.5 秒",
            1000 => "1 秒（推荐）",
            2000 => "2 秒",
            _ => "自定义",
        };
        let checked = if cfg.interval_ms == ms { MF_CHECKED } else { 0 };
        append_item(interval_menu, MF_STRING | checked, CMD_INTERVAL_BASE + idx, label);
    }
    append_submenu(menu, interval_menu, "刷新频率");

    append_item(menu, MF_SEPARATOR, 0, "");
    append_item(menu, MF_STRING, CMD_EXIT, "退出");

    let mut pt: POINT = std::mem::zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let chosen = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        null_mut(),
    ) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    handle_menu_command(ctrl, chosen, autostart_on);
}

fn handle_menu_command(ctrl: &Arc<MonitorController>, cmd: usize, autostart_on: bool) {
    match cmd {
        0 => {}
        CMD_AUTOSTART => {
            let target = !autostart_on;
            match autostart::set_enabled(target) {
                Ok(()) => ctrl.update_config(|c| c.autostart = target),
                Err(err) => win::show_message_box(
                    TRAY_TITLE,
                    &format!("设置开机自启动失败：{err}"),
                    true,
                ),
            }
        }
        CMD_PAUSED => ctrl.update_config(|c| c.paused = !c.paused),
        CMD_EXIT => {
            let hwnd = TRAY_HWND.load(Ordering::SeqCst) as HWND;
            if !hwnd.is_null() {
                unsafe { PostMessageW(hwnd, WM_APP_EXIT, 0, 0) };
            }
        }
        c if c >= CMD_INTERVAL_BASE && c < CMD_INTERVAL_BASE + INTERVAL_CHOICES_MS.len() => {
            let ms = INTERVAL_CHOICES_MS[c - CMD_INTERVAL_BASE];
            ctrl.update_config(|cfg| cfg.interval_ms = ms);
        }
        _ => {}
    }
}

unsafe fn append_item(menu: HMENU, flags: u32, id: usize, label: &str) {
    let wide = win::wide(label);
    AppendMenuW(menu, flags, id, wide.as_ptr());
}

unsafe fn append_submenu(parent: HMENU, child: HMENU, label: &str) {
    let wide = win::wide(label);
    AppendMenuW(parent, MF_POPUP, child as usize, wide.as_ptr());
}

fn format_temp_value(snap: &MonitorSnapshot) -> String {
    match snap.temp_status {
        TempStatus::Ok(c) => format!("{:.0}°C", c),
        TempStatus::PawnIoMissing => "未安装 PawnIO".into(),
        TempStatus::AccessDenied => "需要管理员权限".into(),
        TempStatus::UnsupportedCpu => "不支持的 CPU".into(),
        TempStatus::ReadFailed => "温度读取失败".into(),
    }
}

fn format_status_line(snap: &MonitorSnapshot) -> String {
    let dev = if snap.paused {
        "已暂停"
    } else if snap.device_connected {
        "TH-240 已连接"
    } else {
        "TH-240 未连接"
    };
    let temp = format_temp_value(snap);
    format!("{dev} | CPU {temp}")
}

fn format_tooltip(snap: &MonitorSnapshot) -> String {
    format!("{}\n{}", snap.cpu_name, format_status_line(snap))
}
