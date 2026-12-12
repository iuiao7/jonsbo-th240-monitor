//! Portable INI configuration stored next to the executable (`jonsbo-th240-monitor.ini`).

use crate::win;
use std::fs;
use std::path::{Path, PathBuf};

/// Supported refresh intervals in milliseconds.
pub const INTERVAL_CHOICES_MS: &[u64] = &[500, 1000, 2000];

/// User preferences persisted in portable INI format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub interval_ms: u64,
    pub paused: bool,
    pub autostart: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            interval_ms: 1000,
            paused: false,
            autostart: false,
        }
    }
}

impl Config {
    /// Returns the portable config path next to the executable.
    pub fn file_path() -> PathBuf {
        win::exe_dir().join("jonsbo-th240-monitor.ini")
    }

    /// Loads config from `jonsbo-th240-monitor.ini`, falling back to defaults on any error.
    pub fn load() -> Self {
        Self::load_from(&Self::file_path())
    }

    /// Loads config from an explicit path (testable helper).
    pub fn load_from(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(_) => Self::default(),
        }
    }

    /// Saves config to `jonsbo-th240-monitor.ini`, silently ignoring read-only media errors.
    pub fn save(&self) {
        let _ = self.save_to(&Self::file_path());
    }

    /// Saves config to an explicit path.
    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        fs::write(path, self.serialize())
    }

    /// Parses INI key-value pairs into a validated `Config`.
    pub fn parse(text: &str) -> Self {
        let mut cfg = Self::default();
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[') {
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                continue;
            };
            let val = val.trim();
            match key.trim() {
                "interval_ms" => {
                    if let Ok(ms) = val.parse::<u64>() {
                        if INTERVAL_CHOICES_MS.contains(&ms) {
                            cfg.interval_ms = ms;
                        }
                    }
                }
                "paused" => cfg.paused = parse_bool(val),
                "autostart" => cfg.autostart = parse_bool(val),
                _ => {}
            }
        }
        cfg
    }

    /// Serializes this `Config` into human-readable INI text.
    pub fn serialize(&self) -> String {
        format!(
            "[jonsbo-th240-monitor]\r\ninterval_ms={}\r\npaused={}\r\nautostart={}\r\n",
            self.interval_ms,
            u8::from(self.paused),
            u8::from(self.autostart),
        )
    }
}

fn parse_bool(val: &str) -> bool {
    val == "1" || val.eq_ignore_ascii_case("true")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_valid_config() {
        let cfg = Config {
            interval_ms: 500,
            paused: true,
            autostart: true,
        };
        let parsed = Config::parse(&cfg.serialize());
        assert_eq!(parsed, cfg);
    }

    #[test]
    fn ignores_invalid_values_and_comments() {
        let raw = "\
            ; comment\n\
            [jonsbo-th240-monitor]\n\
            interval_ms = 99999\n\
            paused = true\n\
            unknown = abc\n";
        let parsed = Config::parse(raw);
        assert_eq!(parsed.interval_ms, 1000);
        assert!(parsed.paused);
        assert!(!parsed.autostart);
    }
}
