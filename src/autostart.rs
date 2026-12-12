//! Windows Task Scheduler autostart manager.
//!
//! Registers a per-user `LogonTrigger` task running with `HighestAvailable` privilege so
//! the portable executable starts automatically at login without triggering a UAC prompt.

use crate::win;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

const TASK_NAME: &str = "JonsboTh240Monitor";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Returns `true` when the scheduled task exists and points to the current executable path.
pub fn is_enabled_for_current_exe() -> bool {
    let current = win::exe_path();
    matches!(
        read_task_command(),
        Ok(ref cmd) if std::path::Path::new(cmd).as_os_str().eq_ignore_ascii_case(current.as_os_str())
    )
}

/// Enables or disables the autostart scheduled task.
pub fn set_enabled(enable: bool) -> Result<(), String> {
    if enable {
        create_or_update_task()
    } else {
        delete_task()
    }
}

/// Re-registers the autostart task when `autostart` is configured and the portable exe moved.
pub fn sync_if_needed(want_autostart: bool) {
    if want_autostart && !is_enabled_for_current_exe() {
        let _ = create_or_update_task();
    }
}

fn create_or_update_task() -> Result<(), String> {
    let user = current_user_id();
    let exe = win::exe_path();
    let exe_str = exe.to_string_lossy();
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
      <Delay>PT5S</Delay>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>6</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe_esc}</Command>
    </Exec>
  </Actions>
</Task>
"#,
        user = escape_xml(&user),
        exe_esc = escape_xml(&exe_str),
    );

    let temp_xml = std::env::temp_dir().join(format!(
        "JonsboTh240Monitor-{}-{}.xml",
        std::process::id(),
        win::tick_ms()
    ));
    let mut utf16_bytes = Vec::with_capacity(2 + xml.len() * 2);
    utf16_bytes.extend_from_slice(&[0xFF, 0xFE]); // UTF-16 LE BOM required by schtasks /XML
    utf16_bytes.extend(xml.encode_utf16().flat_map(|c| c.to_le_bytes()));

    let outcome = (|| {
        std::fs::write(&temp_xml, &utf16_bytes).map_err(|e| e.to_string())?;
        let xml_arg = temp_xml.to_string_lossy().into_owned();
        run_schtasks(&["/Create", "/TN", TASK_NAME, "/XML", &xml_arg, "/F"])?;

        // Verify the persisted task command matches our exe rather than a swapped temp file.
        match read_task_command() {
            Ok(cmd) if PathBuf::from(&cmd).as_os_str().eq_ignore_ascii_case(exe.as_os_str()) => Ok(()),
            Ok(other) => {
                let _ = run_schtasks(&["/Delete", "/TN", TASK_NAME, "/F"]);
                Err(format!("任务校验失败，指向了意外路径: {other}"))
            }
            Err(e) => {
                let _ = run_schtasks(&["/Delete", "/TN", TASK_NAME, "/F"]);
                Err(e)
            }
        }
    })();

    let _ = std::fs::remove_file(&temp_xml);
    outcome
}

fn delete_task() -> Result<(), String> {
    if !task_file_path().exists() && run_schtasks(&["/Query", "/TN", TASK_NAME]).is_err() {
        return Ok(());
    }
    run_schtasks(&["/Delete", "/TN", TASK_NAME, "/F"])
}

fn current_user_id() -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    match std::env::var("USERDOMAIN") {
        Ok(domain) if !domain.is_empty() && !user.is_empty() => format!("{domain}\\{user}"),
        _ => user,
    }
}

fn task_file_path() -> PathBuf {
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    PathBuf::from(windir).join("System32").join("Tasks").join(TASK_NAME)
}

fn read_task_command() -> Result<String, String> {
    let raw = std::fs::read(task_file_path()).map_err(|e| e.to_string())?;
    let text = decode_task_xml(&raw);
    parse_single_command(&text)
}

fn decode_task_xml(raw: &[u8]) -> String {
    // Windows Task Scheduler stores task XML in UTF-16LE (often starting with BOM 0xFF 0xFE).
    if raw.starts_with(&[0xFF, 0xFE]) || (raw.len() >= 4 && raw[1] == 0 && raw[3] == 0) {
        let start = if raw.starts_with(&[0xFF, 0xFE]) { 2 } else { 0 };
        let units: Vec<u16> = raw[start..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(raw).into_owned()
    }
}

fn parse_single_command(xml: &str) -> Result<String, String> {
    let commands: Vec<&str> = xml
        .split("<Command>")
        .skip(1)
        .filter_map(|part| part.split_once("</Command>").map(|(cmd, _)| cmd.trim()))
        .collect();
    if commands.len() != 1 {
        return Err(format!("任务包含 {} 个执行命令", commands.len()));
    }
    Ok(unescape_xml(commands[0]))
}

fn run_schtasks(args: &[&str]) -> Result<(), String> {
    let windir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let schtasks_exe = PathBuf::from(windir).join("System32").join("schtasks.exe");

    let mut child = Command::new(schtasks_exe)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    let mut stderr = child.stderr.take().expect("stderr piped");
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).trim().to_string()
    });

    let start = win::tick_ms();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let err = reader.join().unwrap_or_default();
                return if status.success() {
                    Ok(())
                } else {
                    Err(if err.is_empty() {
                        format!("schtasks 退出码 {:?}", status.code())
                    } else {
                        err
                    })
                };
            }
            Ok(None) if win::tick_ms().saturating_sub(start) > 10_000 => {
                let _ = child.kill();
                return Err("schtasks 执行超时".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn unescape_xml(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escape_round_trips() {
        let sample = r#"C:\Program Files\A & B's "Tool"\app.exe"#;
        assert_eq!(unescape_xml(&escape_xml(sample)), sample);
    }

    #[test]
    fn parses_command_from_utf16_task_xml() {
        let xml = "<Task><Actions><Exec><Command>C:\\Tools\\app&amp;1.exe</Command></Exec></Actions></Task>";
        let mut raw = vec![0xFF, 0xFE];
        raw.extend(xml.encode_utf16().flat_map(|c| c.to_le_bytes()));
        let decoded = decode_task_xml(&raw);
        assert_eq!(parse_single_command(&decoded).unwrap(), "C:\\Tools\\app&1.exe");
    }
}
